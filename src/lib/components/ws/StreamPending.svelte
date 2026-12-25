<script lang="ts">
  import { onMount } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import { tauriInvoke } from '$lib/stores/redis';
  import { errorText, notify } from '$lib/stores/toast';
  import { duration } from '$lib/streamGroups';
  import { streamTime, type StreamPageResult } from '$lib/search/streamRange';
  import type { Scope, PendingPage, StreamConsumer, StreamGroup } from '$lib/types';
  import type { StreamActions } from './StreamTable.svelte';

  export let scope: Scope;
  export let keyB64: string;
  export let group: StreamGroup;
  export let consumers: StreamConsumer[];
  export let initialOwner: StreamConsumer | null;
  export let actions: StreamActions;
  export let onBack: () => void;

  let owner: string | null = initialOwner?.name_b64 ?? null;
  let idle = 0;
  let minutes = 5;
  let page: PendingPage | null = null;
  let cursors: (string | null)[] = [null];
  let attempted = cursors;
  let loading = false;
  let opening: string | null = null;
  let error = '';
  let generation = 0;
  let alive = true;
  $: absentOwner = owner != null && !consumers.some(c => c.name_b64 === owner);

  onMount(() => {
    void refresh();
    return () => { alive = false; generation++; };
  });

  export async function refresh() {
    if (!loading && !opening) await load(cursors);
  }

  async function load(target: (string | null)[]) {
    attempted = target;
    const token = ++generation;
    error = '';
    loading = true;
    try {
      const result = await tauriInvoke<PendingPage>('stream_pending_page', {
        scope, keyB64, groupB64: group.name_b64, consumerB64: owner,
        minIdleMs: idle, start: target[target.length - 1], limit: 50,
      });
      if (!alive || token !== generation) return;
      cursors = target;
      page = result;
    } catch (e) {
      if (alive && token === generation) error = errorText(e);
    } finally {
      if (token === generation) loading = false;
    }
  }

  function filter(consumer: string | null, ms: number) {
    owner = consumer;
    idle = ms;
    page = null;
    cursors = [null];
    void load(cursors);
  }

  async function inspect(id: string) {
    if (opening) return;
    opening = id;
    try {
      const result = await tauriInvoke<StreamPageResult>('stream_range_page', {
        scope, keyB64, minId: id, maxId: id, ascending: true, limit: 1,
      });
      if (!alive) return;
      const entry = result.entries[0];
      if (!entry) {
        notify('消息正文已不存在，可能已删除或被 Stream 裁剪。待确认记录未改动。', 'info');
        return;
      }
      actions.open(entry.id, entry.fields);
    } catch (e) {
      if (alive) notify(errorText(e), 'error');
    } finally {
      opening = null;
    }
  }
</script>

<div class="pending">
  <div class="bar">
    <button class="back" on:click={onBack}><Icons name="arrow-left" size={13} /> 返回组列表</button>
    <strong title={group.name}>{group.name || '（空名称）'}</strong>
    <span>待确认 {group.pending.toLocaleString()}</span>
  </div>
  <div class="bar">
    <select aria-label="按消费者筛选" disabled={!!opening} value={owner == null ? '*' : owner}
      on:change={e => filter(e.currentTarget.value === '*' ? null : e.currentTarget.value, idle)}>
      <option value="*">全部消费者</option>
      {#if absentOwner}<option value={owner ?? ''}>{initialOwner?.name_b64 === owner ? initialOwner?.name : '原消费者'}（未列出）</option>{/if}
      {#each consumers as consumer (consumer.name_b64)}
        <option value={consumer.name_b64}>{consumer.name || '（空名称）'} · {consumer.pending}</option>
      {/each}
    </select>
    <select aria-label="最短待确认时长" title="Redis 6.2+，按距最近投递或认领的时长筛选。待确认消息较多时可能耗时。" disabled={!!opening} value={String(idle)} on:change={e => filter(owner, Number(e.currentTarget.value))}>
      <option value="0">全部时长</option>
      <option value="60000">至少 1 分钟</option>
      <option value="300000">至少 5 分钟</option>
      <option value="1800000">至少 30 分钟</option>
      <option value="3600000">至少 1 小时</option>
      <option value="86400000">至少 1 天</option>
    </select>
    <select aria-label="前后文时间范围" bind:value={minutes}>
      {#each [1, 5, 30] as m}<option value={m}>前后 {m} 分钟</option>{/each}
    </select>
  </div>
  <div class="bar">
    <span aria-live="polite">{loading ? '读取中…' : '第 ' + cursors.length + ' 页 · 本页 ' + (page?.rows.length ?? 0) + ' 条'}</span>
    <button disabled={loading || !!opening || cursors.length < 2} on:click={() => load(cursors.slice(0, -1))}>上一页</button>
    <button disabled={loading || !!opening || !page?.next_start} on:click={() => page?.next_start && load([...cursors, page.next_start])}>下一页</button>
  </div>
  {#if error}<div class="error" role="alert">{error} <button disabled={!!opening} on:click={() => load(attempted)}>重试</button></div>{/if}
  {#if page?.rows.length}
    <div class="rows">
      <table>
        <thead><tr><th>消息时间 / ID</th><th>消费者</th><th>未确认时长</th><th>投递次数</th><th>操作</th></tr></thead>
        <tbody>
          {#each page.rows as row (row.id)}
            {@const time = streamTime(row.id)}
            <tr>
              <td>
                <button class="link" disabled={!!opening} on:click={() => inspect(row.id)} title="读取并查看消息正文">
                  {time || '查看正文'}
                </button>
                <button class="link id" title="复制完整条目 ID" on:click={() => actions.copy(row.id, '已复制条目 ID')}>{row.id}</button>
              </td>
              <td class="owner" title={row.consumer}>{row.consumer || '（空名称）'}</td>
              <td title={row.idle_ms + ' ms'}><span class="compact">空闲 </span>{duration(row.idle_ms)}</td>
              <td class:repeat={row.deliveries > 1}><span class="compact">投递 </span>{row.deliveries.toLocaleString()}<span class="compact"> 次</span></td>
              <td>
                <button class="link" disabled={!!opening} on:click={() => inspect(row.id)}>{opening === row.id ? '读取中…' : '详情'}</button>
                <button class="link" disabled={!!opening} title={'查看前后 ' + minutes + ' 分钟'} on:click={() => actions.context(row.id, minutes)}>前后文</button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else if page && !loading && !error}
    <div class="empty">当前页没有符合条件的待确认消息。</div>
  {/if}
  <p>未确认时长从最近一次投递或认领开始计算。查看消息不会修改投递次数或确认状态。</p>
</div>

<style>
  .pending { container-type: inline-size; display: flex; flex-direction: column; gap: 8px; min-height: 0; font-size: 12px; }
  .bar { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; color: var(--text-secondary); }
  .bar strong { flex: 1; min-width: 80px; text-overflow: ellipsis; white-space: nowrap; overflow: hidden; color: var(--text-primary); }
  .bar span { margin-right: auto; }
  button, select { border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); border: 1px solid var(--border); height: 26px; padding: 0 7px; font-size: 12px; cursor: pointer; }
  select:first-child { flex: 1; min-width: 115px; max-width: 100%; }
  .back { display: inline-flex; align-items: center; gap: 4px; }
  button:disabled { opacity: .5; cursor: default; }
  button:hover:not(:disabled) { background: var(--bg-hover); }
  .rows { overflow: auto; min-height: 145px; border: 1px solid var(--border); border-radius: var(--radius-sm); }
  table { width: 100%; min-width: 568px; table-layout: fixed; border-collapse: collapse; }
  td, th { text-align: left; padding: 6px; border-bottom: 1px solid var(--border); overflow-wrap: anywhere; }
  th { font-weight: 500; font-size: 11px; color: var(--text-secondary); background: var(--bg-raised); position: sticky; top: 0; }
  th:first-child { width: 174px; }
  th:nth-child(3) { width: 96px; }
  th:nth-child(4) { width: 62px; }
  th:last-child { width: 98px; }
  tr:hover td { background: var(--bg-hover); }
  .link { color: var(--accent-text); background: transparent; border: none; padding: 0 3px; height: auto; line-height: 1.7; }
  .link:hover { text-decoration: underline; }
  .link.id { display: block; max-width: 100%; overflow-wrap: anywhere; font: 11px var(--font-mono); color: var(--text-secondary); }
  p, .empty { color: var(--text-muted); font-size: 11px; }
  .empty { padding: 25px 0; text-align: center; }
  .compact { display: none; }
  @container (max-width: 595px) {
    table, tbody { display: block; min-width: 0; }
    thead { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); overflow: hidden; }
    tr { display: grid; grid-template-columns: minmax(0,1fr) auto auto; align-items: center; padding: 7px; gap: 4px 8px; border-bottom: 1px solid var(--border); }
    td { padding: 0; border: none; font-size: 11px; }
    td:first-child { grid-column: 1 / 3; }
    td:last-child { grid-column: 3; grid-row: 1; white-space: nowrap; }
    .link.id { text-align: left; }
    .compact { display: inline; }
    .owner { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  }
  .repeat { color: var(--warning); font-weight: 600; }
  .error { color: var(--error); overflow-wrap: anywhere; }
</style>
