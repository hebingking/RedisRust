<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import { savedConnections, tauriInvoke } from '$lib/stores/redis';
  import { connRuntime, ensureConnected, type WsTab } from '$lib/stores/workspace';
  import type { Scope, SlowLogEntry } from '$lib/types';

  export let tab: WsTab;

  let connId = tab.connectionId || '';
  $: conn = $savedConnections.find((c) => c.id === connId);
  $: rt = $connRuntime[connId];

  let scope: Scope | null = null;
  let loading = false;
  let connecting = false;
  let error = '';
  let entries: SlowLogEntry[] = [];
  let count = 50;
  let showArgs = false;
  let loadedAt: string | null = null;
  let hasLoaded = false;
  let throttleMax: {
    slowlog_max_len?: string;
    slowlog_log_slower_than?: string;
  } = {};

  onMount(async () => {
    window.addEventListener('ws-refresh', onRefresh);
    await load();
  });
  onDestroy(() => window.removeEventListener('ws-refresh', onRefresh));
  function onRefresh() {
    void load();
  }

  async function ensureScope(): Promise<boolean> {
    if (!conn) {
      error = '连接不存在';
      return false;
    }
    if (scope && $connRuntime[connId]?.epoch === scope.connectionEpoch) return true;
    connecting = true;
    try {
      const epoch = await ensureConnected(conn);
      scope = { connectionId: connId, connectionEpoch: epoch, db: 0 };
      return true;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      return false;
    } finally {
      connecting = false;
    }
  }

  async function load() {
    error = '';
    if (!(await ensureScope())) return;
    loading = true;
    try {
      const list = await tauriInvoke<SlowLogEntry[]>('slowlog_get', { scope, count, includeArgs: showArgs });
      entries = list;
      loadedAt = new Date().toLocaleTimeString();
      hasLoaded = true;
      throttleMax = {};
      // 可选读取阈值（无权限时忽略，不影响主列表）
      try {
        const cfg = await tauriInvoke<string[]>('execute_command_scoped', { scope, command: 'CONFIG GET slowlog-log-slower-than' }).catch(() => '');
        void cfg;
      } catch {}
    } catch (e) {
      entries = [];
      error = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  async function toggleArgs() {
    showArgs = !showArgs;
    await load();
  }

  function changeCount(v: number) {
    count = v;
    void load();
  }

  function fmtTime(ts: number): string {
    if (!ts) return '—';
    const d = new Date(ts * 1000);
    const p = (x: number) => String(x).padStart(2, '0');
    return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  }

  function fmtDur(us: number): string {
    if (us >= 1_000_000) return `${(us / 1_000_000).toFixed(2)} s`;
    if (us >= 1000) return `${(us / 1000).toFixed(2)} ms`;
    return `${us} μs`;
  }

  $: maxDur = entries.reduce((m, e) => Math.max(m, e.durationMicros), 0);
</script>

<div class="slow-page">
  <div class="head">
    <b><Icons name="clock" size={14} /> 慢日志</b>
    <span class="conn-name">{conn?.name || connId}</span>
    {#if rt?.overview}<span class="muted">v{rt.overview.version}</span>{/if}
    <span class="spacer"></span>
    <label>条数
      <select value={count} on:change={(e) => changeCount(Number((e.currentTarget as HTMLSelectElement).value))}>
        {#each [20, 50, 100, 200, 500] as n}<option value={n}>{n}</option>{/each}
      </select>
    </label>
    <label class="chk"><input type="checkbox" checked={showArgs} on:change={toggleArgs} /> 显示参数（默认隐藏，不泄露业务数据）</label>
    <button class="btn" disabled={loading} on:click={load}><span class:spinning={loading}><Icons name="refresh" size={12} /></span> 刷新 (F5)</button>
  </div>

  {#if error}
    <div class="banner err">
      <Icons name="alert" size={13} />
      <span>{error}</span>
      {#if error.includes('权限') || error.includes('NOPERM')}
        <span class="muted">当前用户缺少 SLOWLOG 权限，需要 ACL 授权 slowlog 命令。</span>
      {/if}
      <button class="link-btn" on:click={load}>重试</button>
    </div>
  {:else if loading && !hasLoaded}
    <div class="state"><span class="spin"><Icons name="refresh" size={15} /></span> 正在读取慢日志…</div>
  {:else if !hasLoaded}
    <div class="state"><button class="btn primary" on:click={load}>连接并加载慢日志</button></div>
  {:else}
    <div class="meta-line">
      <span>共返回 <b>{entries.length}</b> 条（最多 {count} 条）{loadedAt ? ` · 刷新于 ${loadedAt}` : ''}</span>
      {#if entries.length > 0}<span class="muted">最慢 {fmtDur(maxDur)} · 条目按执行时间倒序（最新在前）</span>{/if}
      {#if !showArgs}<span class="muted">参数已隐藏</span>{/if}
    </div>
    {#if entries.length === 0}
      <div class="state">没有慢日志记录（可能未超过 slowlog-log-slower-than 阈值，或已被清空）。</div>
    {:else}
      <div class="tbl-wrap">
        <table class="tbl">
          <thead>
            <tr>
              <th class="w-id">ID</th>
              <th class="w-time">时间</th>
              <th class="w-dur">耗时</th>
              <th class="w-cnt">参数个数</th>
              {#if showArgs}<th>参数（已按显示规则转义）</th>{:else}<th>参数</th>{/if}
            </tr>
          </thead>
          <tbody>
            {#each entries as e (e.id)}
              <tr>
                <td class="mono w-id">{e.id}</td>
                <td class="mono w-time">{fmtTime(e.timestamp)}</td>
                <td class="mono w-dur" title={`${e.durationMicros} 微秒`}>
                  <span class="durbar"><i style={`width:${maxDur > 0 ? Math.max(2, (e.durationMicros / maxDur) * 100) : 0}%`}></i></span>
                  {fmtDur(e.durationMicros)}
                </td>
                <td class="mono w-cnt">{e.argCount}</td>
                {#if showArgs}
                  <td class="mono wrap">{#each e.args as a, i}<span class="arg" class:cmd-arg={i === 0}>{a}</span>{/each}</td>
                {:else}
                  <td class="muted">已隐藏（勾选“显示参数”后重新加载）</td>
                {/if}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}
</div>

<style>
  .slow-page { flex: 1; display: flex; flex-direction: column; min-height: 0; background: var(--bg-panel); }
  .head { display: flex; align-items: center; gap: 9px; padding: 8px 12px; border-bottom: 1px solid var(--border); font-size: 12.5px; flex-wrap: wrap; }
  .head b { display: inline-flex; align-items: center; gap: 5px; }
  .conn-name { color: var(--text-secondary); }
  .muted { color: var(--text-muted); font-size: 11.5px; }
  .spacer { flex: 1; }
  .head label { display: inline-flex; align-items: center; gap: 5px; font-size: 11.5px; color: var(--text-secondary); }
  .head select { height: 27px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-input); color: var(--text-primary); font-size: 12px; padding: 0 4px; outline: none; }
  .chk { cursor: pointer; }
  .btn { display: inline-flex; align-items: center; gap: 4px; height: 27px; padding: 0 9px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; }
  .btn:hover:not(:disabled) { background: var(--bg-hover); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .btn:disabled { opacity: 0.55; cursor: default; }
  .spinning { animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .banner { display: flex; align-items: center; gap: 6px; margin: 10px 12px 0; padding: 7px 10px; border-radius: var(--radius-sm); font-size: 12px; flex-wrap: wrap; }
  .banner.err { color: var(--error); background: var(--error-weak); }
  .link-btn { border: none; background: transparent; color: var(--accent-text); font-size: 11.5px; cursor: pointer; }
  .state { flex: 1; display: flex; align-items: center; justify-content: center; gap: 8px; color: var(--text-muted); font-size: 12.5px; padding: 30px; }
  .meta-line { display: flex; align-items: center; gap: 10px; padding: 7px 12px; font-size: 11.5px; color: var(--text-secondary); flex-wrap: wrap; border-bottom: 1px solid var(--border); }
  .meta-line b { color: var(--text-primary); }
  .tbl-wrap { flex: 1; overflow: auto; min-height: 0; }
  .tbl { width: 100%; border-collapse: collapse; font-size: 12px; table-layout: fixed; }
  .tbl th { position: sticky; top: 0; background: var(--bg-raised); color: var(--text-muted); font-size: 11px; font-weight: 600; text-align: left; padding: 6px 8px; border-bottom: 1px solid var(--border); z-index: 1; }
  .tbl td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .tbl tbody tr:hover td { background: var(--bg-hover); }
  .mono { font-family: var(--font-mono); font-size: 11.5px; }
  .wrap { white-space: pre-wrap; word-break: break-all; }
  .w-id { width: 64px; }
  .w-time { width: 136px; }
  .w-dur { width: 150px; }
  .w-cnt { width: 78px; text-align: right; }
  .durbar { display: inline-block; width: 46px; height: 5px; border-radius: 3px; background: var(--bg-active); overflow: hidden; vertical-align: middle; margin-right: 5px; }
  .durbar i { display: block; height: 100%; background: var(--warning); border-radius: 3px; }
  .arg { display: inline-block; margin-right: 8px; color: var(--text-primary); }
  .arg.cmd-arg { color: var(--accent-text); font-weight: 600; }
</style>
