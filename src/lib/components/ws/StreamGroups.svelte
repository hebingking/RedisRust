<script lang="ts">
  import { onMount } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import { tauriInvoke } from '$lib/stores/redis';
  import { errorText } from '$lib/stores/toast';
  import { activity, deliveryProgress, duration, eachGroup, groupTotals } from '$lib/streamGroups';
  import { streamTime } from '$lib/search/streamRange';
  import type { Scope, StreamConsumer, StreamGroup } from '$lib/types';
  import type { StreamActions } from './StreamTable.svelte';
  import StreamPending from './StreamPending.svelte';

  export let scope: Scope;
  export let keyB64: string;
  export let actions: StreamActions;
  export let onCount: (n: number) => void;

  let groups: StreamGroup[] = [];
  let ids = new Set<string>();
  let visibleLimit = 100;
  let completed = 0;
  let members = new Map<string, StreamConsumer[]>();
  let failures = new Map<string, string>();
  let expanded = new Set<string>();
  let limits = new Map<string, number>();
  const requests = new Map<string, Promise<void>>();
  let selected: { id: string; owner: StreamConsumer | null } | null = null;
  let pendingPanel: StreamPending | undefined;
  let query = '';
  let searched = '';
  let searching = false;
  let loading = false;
  let error = '';
  let updated = '';
  let timer: ReturnType<typeof setInterval> | undefined;
  let alive = true;
  let searchToken = 0;

  $: totals = groupTotals(groups);
  $: needle = query.trim().toLowerCase();
  $: activeGroup = groups.find(g => g.name_b64 === selected?.id);
  // 跨组查询期间只显示进度，避免每返回一组都重新筛选之前的所有消费者。
  $: matches = searching ? [] : groups.map(group => {
    const list = failures.has(group.name_b64) ? undefined : members.get(group.name_b64);
    const byGroup = !needle || (!searched && group.name.toLowerCase().includes(needle));
    const rows = byGroup ? list : list?.filter(c => c.name.toLowerCase().includes(needle));
    return { group, byGroup, rows };
  }).filter(item => item.byGroup || item.rows?.length);

  onMount(() => {
    void refresh();
    return () => {
      alive = false;
      searchToken++;
      clearInterval(timer);
    };
  });

  function schedule(seconds: number) {
    clearInterval(timer);
    if (seconds) timer = setInterval(() => {
      if (!document.hidden) void refresh();
    }, seconds * 1000);
  }

  function getMembers(id: string) {
    const running = requests.get(id);
    if (running) return running;
    const request = tauriInvoke<StreamConsumer[]>('stream_consumers_scoped', {
      scope, keyB64, groupB64: id,
    }).then(rows => {
      if (!alive || !ids.has(id)) return;
      members.set(id, rows);
      members = members;
      failures.delete(id);
      failures = failures;
    }).catch(e => {
      if (!alive || !ids.has(id)) return;
      members.delete(id);
      members = members;
      failures.set(id, errorText(e));
      failures = failures;
    }).finally(() => requests.delete(id));
    requests.set(id, request);
    return request;
  }

  export async function refresh() {
    if (!alive || loading || searching) return;
    loading = true;
    error = '';
    try {
      const result = await tauriInvoke<StreamGroup[]>('stream_groups_scoped', {scope, keyB64});
      if (!alive) return;
      groups = result;
      updated = new Date().toLocaleTimeString();
      onCount(groups.length);
      ids = new Set(groups.map(g => g.name_b64));
      if (selected && !ids.has(selected.id)) {
        selected = null;
        error = '该消费者组已不存在。';
      }
      expanded = new Set([...expanded].filter(id => ids.has(id)));
      members = new Map([...members].filter(([id]) => ids.has(id)));
      failures = new Map([...failures].filter(([id]) => ids.has(id)));
      limits = new Map([...limits].filter(([id]) => ids.has(id)));
      if (selected) {
        await Promise.all([getMembers(selected.id), pendingPanel?.refresh()]);
      } else {
        const visible = matches.slice(0, visibleLimit).map(row => row.group.name_b64);
        await eachGroup(visible.filter(id => expanded.has(id)), () => alive && !selected, getMembers);
      }
    } catch (e) {
      if (alive) error = errorText(e);
    } finally {
      loading = false;
    }
  }

  function toggle(id: string) {
    if (expanded.has(id)) expanded.delete(id);
    else {
      expanded.add(id);
      void getMembers(id);
    }
    expanded = expanded;
  }

  function stopSearch() {
    searchToken++;
    searching = false;
    searched = '';
    visibleLimit = 100;
  }

  async function searchAll() {
    if (loading || searching || !needle) return;
    const token = ++searchToken;
    completed = 0;
    searching = true;
    const current = () => alive && token === searchToken;
    const found = new Set<string>();
    await eachGroup(groups, current, async g => {
      await getMembers(g.name_b64);
      if (!current()) return;
      completed++;
      if (!failures.has(g.name_b64) && members.get(g.name_b64)?.some(c => c.name.toLowerCase().includes(needle))) {
        found.add(g.name_b64);
      }
    });
    if (current()) {
      expanded = new Set([...expanded, ...found]);
      searched = needle;
      searching = false;
    }
  }

  function openPending(id: string, owner: StreamConsumer | null = null) {
    if (searching) stopSearch();
    selected = { id, owner };
    if (!members.has(id) || failures.has(id)) void getMembers(id);
  }

  function interaction(c: StreamConsumer) {
    if (c.inactive_ms == null) return '空闲时间由 Redis 的 idle 字段提供';
    return c.inactive_ms < 0 ? '尚无成功交互' : '距上次成功交互 ' + duration(c.inactive_ms);
  }
</script>

<div class="groups">
  <div class="toolbar">
    <span>{updated ? '组信息更新于 ' + updated : '消费者组'}</span>
    <select aria-label="自动刷新间隔" on:change={e => schedule(Number(e.currentTarget.value))}>
      <option value="0">自动刷新关闭</option>
      {#each [5,10,30,60] as seconds}<option value={seconds}>每 {seconds} 秒刷新</option>{/each}
    </select>
    <button disabled={loading || searching} on:click={refresh}><Icons name="refresh" size={12} />{loading ? '刷新中' : '刷新'}</button>
  </div>
  {#if error}<div role="alert" class="error">{error}</div>{/if}
  {#if activeGroup && selected}
    {#if failures.has(selected.id)}<div class="error">无法更新消费者列表：{failures.get(selected.id)}</div>{/if}
    <StreamPending bind:this={pendingPanel} {scope} {keyB64} group={activeGroup}
      consumers={members.get(selected.id) ?? []} initialOwner={selected.owner}
      {actions} onBack={() => selected = null} />
  {:else if updated}
    <div class="overview">
      <div>消费者组<b>{groups.length.toLocaleString()}</b></div>
      <div title="各组消费者数量之和">消费者<b>{totals.consumers.toLocaleString()}</b></div>
      <div title="各组已投递、尚未确认的消息数之和"><span>待确认</span><b class:warn={totals.pending > 0}>{totals.pending.toLocaleString()}</b></div>
      <div title="各组未投递数之和。Redis 7+ 的 Lag 可能未知">未投递<b>{totals.lag?.toLocaleString() ?? '—'}</b></div>
    </div>
    {#if groups.length}
      <form on:submit|preventDefault={searchAll}>
        <input type="search" placeholder="组名或已加载的消费者" aria-label="筛选组名或已加载的消费者" bind:value={query} on:input={stopSearch} />
        {#if searching}
          <button type="button" on:click={stopSearch}>停止查询</button>
        {:else}
          <button disabled={!needle || loading} title="查询所有组的消费者，按回车也可查询"><Icons name="search" size={12} />跨组查消费者</button>
        {/if}
      </form>
      {#if searching || needle || failures.size}
        <div class="hint" aria-live="polite">
          {searching ? '跨组查询中 ' + completed + ' / ' + groups.length : '匹配 ' + matches.length + ' 个组'}
          {#if needle && !searching}
            {#if searched === needle} · 仅显示匹配的消费者
            {:else} · 消费者仅匹配已加载的数据{/if}
          {/if}
          {#if failures.size}<span class="error"> · {failures.size} 个组的消费者读取失败</span>{/if}
        </div>
      {/if}
      <div class="list">
        <div class="grid heading"><span>组名</span><span>消费者</span><span>待确认</span><span>未投递</span></div>
        {#each matches.slice(0, visibleLimit) as {group, rows} (group.name_b64)}
          {@const id = group.name_b64}
          {@const open = expanded.has(id)}
          {@const last = group.last_delivered_id}
          {@const progress = deliveryProgress(group)}
          {@const limit = limits.get(id) ?? 100}
          <section>
            <div class="grid">
              <button class="name" aria-expanded={open} on:click={() => toggle(id)} title={group.name}>
                <Icons name={open ? 'chevron-down' : 'chevron-right'} size={13} /><strong>{group.name || '（空名称）'}</strong>
              </button>
              <button class="link" title="展开或收起消费者" on:click={() => toggle(id)}>{group.consumers.toLocaleString()}</button>
              <button class="link" class:warn={group.pending > 0} title="查看待确认消息" on:click={() => openPending(id)}>{group.pending.toLocaleString()}</button>
              <span>{group.lag?.toLocaleString() ?? '—'}</span>
            </div>
            <div class="info">
              <span>最后投递 ID</span>
              <button class="link mono" title="复制最后投递 ID" on:click={() => actions.copy(last, '已复制条目 ID')}>{last || '—'}</button>
              {#if last === '0-0'}<span>起始位置</span>{:else if last}<span title="从条目 ID 换算的本地时间，并非消费时间">{streamTime(last)}</span>{/if}
            </div>
            <div class="info">
              <span title="entries-read">已读 {group.entries_read?.toLocaleString() ?? '—'}</span>
              {#if progress != null}
                <span title="已读 ÷（已读 + 未投递），包含尚未确认的消息">投递进度（估算）{progress}%</span>
                <progress max="100" value={progress} aria-label="估算投递进度"></progress>
              {/if}
              <button class="link copy" on:click={() => actions.copy(group.name, '已复制组名')}>复制组名</button>
            </div>
            {#if open}
              <div class="members">
                {#if failures.has(id)}
                  <div class="error">{failures.get(id)} <button on:click={() => getMembers(id)}>重试</button></div>
                {:else if !rows}
                  <div class="hint">正在读取消费者…</div>
                {:else if !rows.length}
                  <div class="hint">暂无消费者</div>
                {:else}
                  <div class="member heading"><span>消费者</span><span>待确认</span><span>空闲时长</span><span>活跃度</span></div>
                  {#each rows.slice(0, limit) as consumer (consumer.name_b64)}
                    {@const status = activity(consumer.idle_ms)}
                    <div class="member">
                      <button class="name" title={consumer.name + ' · 点击复制'} on:click={() => actions.copy(consumer.name, '已复制消费者名称')}><strong>{consumer.name || '（空名称）'}</strong></button>
                      <button class="link" class:warn={consumer.pending > 0} title="查看此消费者的待确认消息" on:click={() => openPending(id, consumer)}>{consumer.pending.toLocaleString()}</button>
                      <span title={interaction(consumer)}>{duration(consumer.idle_ms)}</span>
                      <span class={status.tone} title="按空闲时间估算，无法判断是否离线">{status.label}</span>
                    </div>
                  {/each}
                  {#if rows.length > limit}
                    <button class="link" on:click={() => { limits.set(id, limit + 100); limits = limits; }}>加载更多（{limit} / {rows.length}）</button>
                  {/if}
                {/if}
              </div>
            {/if}
          </section>
        {/each}
        {#if matches.length > visibleLimit}
          <button class="link more" on:click={() => visibleLimit += 100}>查看更多组（{visibleLimit} / {matches.length}）</button>
        {/if}
        {#if !matches.length && !searching}
          <div class="empty">{failures.size ? '部分消费者未能读取，请重试跨组查询。' : '暂无匹配的组或消费者'}</div>
        {/if}
      </div>
      <div class="hint">点击待确认数量查看消息。未投递（Lag）需要 Redis 7+，未知时显示 —。</div>
    {:else}
      <div class="empty">此 Stream 暂无消费者组</div>
    {/if}
  {/if}
</div>

<style>
  .groups { display:flex; flex-direction:column; gap:9px; padding:10px; min-height:0; font-size:12px; font-variant-numeric:tabular-nums; color:var(--text-primary); container-type:inline-size; }
  .toolbar, form, .info, button { display:flex; align-items:center; gap:6px; }
  .toolbar, .info { flex-wrap:wrap; color:var(--text-secondary); font-size:11px; }
  .toolbar > span { margin-right:auto; }
  button, select, input { font:inherit; background:var(--bg-panel); color:var(--text-primary); border:1px solid var(--border); border-radius:var(--radius-sm); padding:0 8px; height:27px; }
  button, select { cursor:pointer; white-space:nowrap; }
  input { flex:1; min-width:0; background:var(--bg-input); }
  button:hover:not(:disabled) { background:var(--bg-hover); color:var(--accent-text); }
  button:disabled { cursor:default; opacity:.55; }
  .overview { display:grid; grid-template-columns:repeat(4, minmax(0,1fr)); background:var(--bg-raised); border:1px solid var(--border); border-radius:var(--radius-sm); color:var(--text-secondary); }
  .overview div { padding:8px 10px; overflow-wrap:anywhere; }
  .overview div + div { border-left:1px solid var(--border); }
  b { display:block; margin-top:4px; font-size:16px; color:var(--text-primary); }
  .list { min-height:135px; overflow:auto; border:1px solid var(--border); border-radius:var(--radius-sm); }
  .grid, .member { display:grid; grid-template-columns:minmax(0, 1fr) repeat(3,minmax(58px,16%)); align-items:center; text-align:right; padding:2px 10px; gap:5px; overflow-wrap:anywhere; }
  .heading { font-size:11px; color:var(--text-muted); padding-block:7px; }
  .heading span:first-child { text-align:left; }
  .grid.heading { position:sticky; top:0; background:var(--bg-raised); z-index:1; }
  section { padding:4px 0 8px; border-top:1px solid var(--border); }
  .name, .link { height:auto; border:none; padding:4px 0; background:transparent; min-width:0; }
  .name { text-align:left; overflow:hidden; }
  strong { white-space:nowrap; overflow:hidden; text-overflow:ellipsis; font-weight:500; }
  .link { color:var(--accent-text); justify-content:flex-end; white-space:normal; overflow-wrap:anywhere; }
  .link:hover { text-decoration:underline; }
  .info { padding:0 10px 0 29px; }
  .mono { font-family:var(--font-mono); }
  .more { margin: 8px auto; }
  .copy { margin-left:auto; }
  progress { width:65px; height:5px; accent-color:var(--accent); }
  .members { margin:5px 8px 0; padding:4px 8px; border-radius:var(--radius-sm); background:var(--bg-raised); }
  .member { grid-template-columns:minmax(0,1fr) minmax(46px,13%) minmax(92px,22%) minmax(72px,16%); padding-inline:0; font-size:11px; }
  .member + .member { border-top:1px solid var(--border); }
  .member strong { font-family:var(--font-mono); }
  .hint, .empty { color:var(--text-muted); font-size:11px; }
  .empty { text-align:center; padding:30px 0; }
  .warn, .idle { color:var(--warning); }
  .error, .quiet { color:var(--error); overflow-wrap:anywhere; }
  .recent { color:var(--success); }
  @container (max-width:360px) {
    .grid { grid-template-columns:minmax(0,1fr) repeat(3,46px); padding-inline:5px; }
    .overview div { padding:6px; font-size:11px; }
    .member { grid-template-columns:minmax(0,1fr) 40px 76px 56px; }
    .info { padding-left:10px; }
  }
</style>
