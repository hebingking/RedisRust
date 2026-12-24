<script lang="ts">
  import Icons from '$lib/components/Icons.svelte';
  import { overviewStats, type Cache, type Counts, type Policy, type Summary } from '$lib/stores/memoryPolicy';

  export let counts: Counts;
  export let cache: Cache;
  export let policy: Policy;
  export let used: number;
  export let cluster = false;
  export let offline = false;
  export let disabled = false;
  export let scan: (dbs: number[]) => void;

  $: stats = overviewStats(counts, cache, cluster);
  $: covered = stats.measured + stats.estimated;
  $: changed = stats.ordered.filter(db => stats.rows[db] && stats.rows[db].keys !== counts[db]).length;
  $: drift = used - cache.used;
  $: showDrift = !offline && !cluster && cache.updated && cache.used && used && Math.abs(drift) >= cache.used * 0.01;
  $: showTrend = policy.keepHistory && policy.trend && stats.ordered.some(db => stats.rows[db]?.previous != null);

  function bytes(n: number) {
    const units = ['B','KB','MB','GB','TB'];
    let i = 0;
    while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
    return (i ? n.toFixed(2) : n) + ' ' + units[i];
  }
  function sign(n: number) { return n > 0 ? '+' : n < 0 ? '−' : ''; }
  function delta(n: number) { return sign(n) + bytes(Math.abs(n)); }
  function stamp(at: number) {
    return new Date(at).toLocaleString('zh-CN', { month:'2-digit', day:'2-digit', hour:'2-digit', minute:'2-digit', hour12:false });
  }
  function line(history: Summary[]) {
    const values = history.filter(h => h.state === 'completed').map(h => h.bytes).reverse();
    if (values.length < 2) return '';
    const min = Math.min(...values), range = Math.max(...values) - min;
    return values.map((v, i) => (2 + 52 * i / (values.length - 1)) + ',' + (range ? 17 - 14 * (v - min) / range : 10)).join(' ');
  }
</script>

<section class="overview" aria-label="内存总览">
  <header>
    <b>内存总览</b>
    <span>{offline ? '离线缓存' : '非空 DB'} · 已全扫 {stats.measured} / {stats.ordered.length}</span>
    {#if stats.estimated}<span>估算 {stats.estimated}</span>{/if}
    {#if !offline}
      <button class="scan" disabled={disabled || !stats.ordered.length} on:click={() => scan(stats.ordered)}
        title="逐个扫描所有非空 DB，仅统计内存"><Icons name="refresh" size={12} />重新分析全部</button>
    {/if}
  </header>
  <div class="metrics">
    <div>
      <span>{offline ? '上次实例内存' : cluster ? '节点内存' : '实例实时内存'}</span>
      <strong title={used.toLocaleString() + ' B'}>{used ? bytes(used) : '—'}</strong>
      <small>Redis used_memory</small>
    </div>
    <div>
      <span>{stats.complete ? '全扫合计' : covered === stats.ordered.length && covered ? '缓存合计' : '已分析小计'}</span>
      <strong title={stats.bytes.toLocaleString() + ' B'}>{covered ? (stats.estimated ? '≈ ' : '') + bytes(stats.bytes) : '—'}</strong>
      <small>{stats.complete ? '同一轮全扫' : stats.estimated ? '含随机抽样估算' : covered ? '部分或不同轮次' : '等待分析'}</small>
    </div>
    <div>
      <span title="（全扫合计 − 全扫时实例内存）÷ 全扫时实例内存">全扫偏差</span>
      <strong>{stats.deviation == null ? '—' : sign(stats.deviation) + Math.abs(stats.deviation * 100).toFixed(2) + '%'}</strong>
      <small title={stats.difference == null ? '' : stats.difference.toLocaleString() + ' B'}>{stats.difference == null ? cluster ? '集群口径不同' : '需同轮全扫' : delta(stats.difference) + ' · 相对 ' + bytes(cache.used)}</small>
    </div>
    <div>
      <span>{offline ? '已记录 Key 数' : '当前 Key 总数'}</span>
      <strong>{stats.keys.toLocaleString()}</strong>
      <small>{stats.ordered.length} 个 DB{!offline && policy.alerts && changed ? ' · ' + changed + ' 个数量变化' : ''}</small>
    </div>
  </div>
  {#if policy.alerts && showDrift}
    <div class="notice">实例内存较上次全扫时变化 {delta(drift)}，缓存可能已过期。</div>
  {/if}
  {#if stats.ordered.length}
    <div class="scroll">
      <table>
        <thead><tr>
          <th>DB</th><th>内存</th><th class="share">全扫占比</th><th>Key 数量</th>
          {#if !offline && policy.alerts}<th>数量变化</th>{/if}
          {#if showTrend}<th>全扫趋势</th>{/if}
          <th>最近分析</th>{#if !offline}<th>操作</th>{/if}
        </tr></thead>
        <tbody>
          {#each stats.ordered as db (db)}
            {@const row = stats.rows[db]}
            {@const pct = stats.complete && stats.bytes ? row.bytes / stats.bytes * 100 : null}
            {@const diff = row ? counts[db] - row.keys : null}
            <tr>
              <td><b>DB{db}</b></td>
              <td title={row ? row.bytes.toLocaleString() + ' B' : ''}>{row ? (row.state === 'estimate' ? '≈ ' : '') + bytes(row.bytes) : '—'}</td>
              <td class="share">
                {#if pct != null}
                  <div class="fraction"><span><i style:width={pct + '%'}></i></span>{pct > 0 && pct < 0.01 ? '<0.01' : pct.toFixed(2)}%</div>
                {:else}—{/if}
              </td>
              <td>{counts[db].toLocaleString()}</td>
              {#if !offline && policy.alerts}
                <td class:change={!!diff} title={row ? '上次分析 ' + row.keys.toLocaleString() + ' keys' : ''}>{diff == null ? '—' : diff === 0 ? '数量未变' : sign(diff) + Math.abs(diff).toLocaleString()}</td>
              {/if}
              {#if showTrend}
                <td>
                  {#if row?.previous != null}
                    <div class="trend" title={'上次全扫 ' + bytes(row.previous)}>
                      <svg viewBox="0 0 56 20" width="46" height="18" aria-hidden="true"><polyline points={line(cache.history[db])} fill="none" stroke="currentColor" stroke-width="1.8" /></svg>
                      {delta(row.bytes - row.previous)}
                    </div>
                  {:else}—{/if}
                </td>
              {/if}
              <td title={row ? new Date(row.at).toLocaleString() + (row.state === 'estimate' ? ' · 样本 ' + row.samples : '') : ''}>
                {row ? (row.state === 'estimate' ? '估算 ' : '全扫 ') + stamp(row.at) : '未分析'}
              </td>
              {#if !offline}
                <td><button disabled={disabled} on:click={() => scan([db])} aria-label={'仅刷新 DB' + db} title={'仅全扫 DB' + db}>刷新</button></td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <div class="empty">尚未发现非空 DB</div>
  {/if}
  <footer>
    {#if stats.estimated}≈ 为抽样估算，少量超大 Key 可能导致较大偏差。
    {:else if stats.complete}占比按各 DB 的 Key 内存之和计算。{#if stats.deviation != null}偏差基准取自 {stamp(cache.updated)} 的实例记录。{/if}
    {:else}全部非空 DB 完成同一轮全扫后显示占比。{/if}
    {#if !offline && policy.alerts}Key 数量不变时，内容仍可能变化。{/if}
  </footer>
</section>

<style>
  .overview { container-type: inline-size; flex: none; min-width: 0; border: 1px solid var(--border); border-radius: var(--radius-lg); overflow: hidden; font-size: 12px; font-variant-numeric: tabular-nums; }
  header { display: flex; align-items: center; flex-wrap: wrap; gap: 10px; padding: 9px 14px; color: var(--text-secondary); }
  header b { color: var(--text-primary); font-size: 13px; }
  button { background: transparent; color: var(--accent-text); border: 0; padding: 2px 0; font-size: 12px; cursor: pointer; }
  button:hover { text-decoration: underline; }
  button:disabled { opacity: .5; cursor: default; text-decoration: none; }
  .scan { margin-left: auto; display: inline-flex; gap: 5px; align-items: center; background: var(--accent); color: white; padding: 5px 10px; border-radius: var(--radius-sm); }
  .scan:hover:enabled { background: var(--accent-hover); text-decoration: none; }
  .metrics { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); border-block: 1px solid var(--border); background: var(--bg-raised); }
  @container (max-width: 670px) {
    .metrics { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .metrics div:nth-child(-n+2) { border-bottom: 1px solid var(--border); }
  }
  .metrics div { display: grid; gap: 4px; padding: 10px 14px; color: var(--text-secondary); }
  strong { font-size: 19px; color: var(--text-primary); }
  small, footer { font-size: 11px; color: var(--text-secondary); }
  footer, .empty, .notice { padding: 8px 14px; }
  .notice, .change { color: var(--warning); }
  .notice { background: var(--warning-weak); }
  .scroll { overflow: auto; max-height: 316px; }
  table { width: 100%; border-spacing: 0; white-space: nowrap; font-size: 12px; }
  th, td { padding: 6px 9px; text-align: right; border-bottom: 1px solid var(--border); }
  th { position: sticky; top: 0; background: var(--bg-panel); color: var(--text-secondary); font-weight: 500; }
  th:first-child, td:first-child { text-align: left; padding-left: 14px; }
  td:last-child, th:last-child { padding-right: 14px; }
  tr:hover td { background: var(--bg-hover); }
  .share { width: 22%; }
  .fraction, .trend { display: flex; align-items: center; gap: 6px; justify-content: end; }
  .fraction span { height: 5px; flex: 1; min-width: 42px; background: var(--bg-active); border-radius: 4px; overflow: hidden; }
  .fraction i { display: block; height: 100%; background: var(--accent); }
  .trend svg { color: var(--accent); }
</style>
