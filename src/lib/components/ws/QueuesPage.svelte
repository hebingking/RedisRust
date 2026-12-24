<script lang="ts">
  import { onMount } from 'svelte';
  import Icons from '$lib/components/Icons.svelte';
  import QueuesPanel from '$lib/components/queues/QueuesPanel.svelte';
  import { savedConnections, tauriInvoke, activeConnectionId, refreshConnectionTabs } from '$lib/stores/redis';
  import { connRuntime, ensureConnected, type WsTab } from '$lib/stores/workspace';
  import { notifyError } from '$lib/stores/toast';

  export let tab: WsTab;

  $: connId = tab.connectionId || '';
  $: db = tab.db ?? 0;
  $: conn = $savedConnections.find((c) => c.id === connId);
  $: rt = $connRuntime[connId];

  let ready = false;
  let busy = false;
  let error = '';

  onMount(async () => {
    await prepare();
  });

  async function prepare() {
    if (!conn) {
      error = '连接不存在';
      return;
    }
    busy = true;
    error = '';
    try {
      await ensureConnected(conn);
      // 只切换旧版活动上下文，不改变作用域化 DB 标签页的连接代次
      await tauriInvoke('set_legacy_context', { id: connId, db });
      // 旧版队列面板依赖 activeConnectionId 与 connectionTabs 这两个兼容 store
      try {
        await refreshConnectionTabs();
      } catch {}
      activeConnectionId.set(connId);
      ready = true;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
      if (error) notifyError(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="q-page">
  <div class="head">
    <b><Icons name="queue" size={14} /> BullMQ 队列</b>
    <span class="conn-name">{conn?.name || connId} · DB{db}</span>
    {#if rt?.overview}<span class="muted">v{rt.overview.version}</span>{/if}
    <span class="spacer"></span>
    <span class="muted">兼容原应用队列面板；只读连接下列表可查看，写操作会被后端拒绝</span>
  </div>
  {#if !ready}
    <div class="gate">
      {#if busy}
        <span class="spin"><Icons name="refresh" size={15} /></span> 正在准备队列上下文…
      {:else}
        <Icons name="alert" size={18} />
        <b>无法加载队列面板</b>
        {#if error}<div class="err">{error}</div>{/if}
        <button class="btn primary" on:click={prepare}>重试</button>
      {/if}
    </div>
  {:else}
    <div class="body">
      <QueuesPanel visible={true} />
    </div>
  {/if}
</div>

<style>
  .q-page { flex: 1; display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--bg-panel); }
  .head { display: flex; align-items: center; gap: 9px; padding: 8px 12px; border-bottom: 1px solid var(--border); font-size: 12.5px; flex-wrap: wrap; }
  .head b { display: inline-flex; align-items: center; gap: 5px; }
  .conn-name { color: var(--text-secondary); }
  .muted { color: var(--text-muted); font-size: 11.5px; }
  .spacer { flex: 1; }
  .gate { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 9px; color: var(--text-secondary); font-size: 12.5px; }
  .err { color: var(--error); }
  .spin { display: inline-flex; animation: spin 1s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  .btn { display: inline-flex; align-items: center; gap: 4px; height: 28px; padding: 0 10px; border: 1px solid var(--border); border-radius: var(--radius-sm); background: var(--bg-panel); color: var(--text-primary); font-size: 12px; cursor: pointer; }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: #fff; }
  .body { flex: 1; min-height: 0; overflow: auto; }
</style>
